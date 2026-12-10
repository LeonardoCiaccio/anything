//! The search query language.
//!
//! ```text
//! budget 2024              both words (AND)
//! "annual report"          exact phrase
//! invoice | receipt        either (OR)
//! report -draft            exclude
//! *.pdf  rep?rt*           wildcards (a whole word, or the whole file name)
//! ext:pdf,docx             extension filter
//! type:doc|image|video…    category filter
//! name:foo  path:src  content:foo    restrict where a term matches
//! size:>10mb  size:1kb..1mb  size:empty
//! modified:today  modified:7d  modified:2024-05  modified:>2024-01-01
//! folder:  file:           only folders / only files
//! regex:^IMG_\d+           regular expression
//! ```
//!
//! Parsing never fails: anything that is not recognised as syntax is treated
//! as literal text, which is what a search box should do. Problems worth
//! telling the user about (an unknown `type:` value, a malformed size) are
//! collected in [`Query::warnings`].

use crate::filetypes::Category;

/// Which index unqualified terms are matched against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum SearchMode {
    /// File names and file contents.
    #[default]
    All,
    /// File names (and paths) only.
    Names,
    /// File contents only.
    Contents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct SearchOptions {
    pub mode: SearchMode,
    /// Match upper/lower case exactly (and accents) in file names.
    pub match_case: bool,
    /// Terms must match whole words.
    pub whole_word: bool,
    /// Treat the whole query as one regular expression.
    pub regex: bool,
    /// Do not replace misspelt words when nothing is found (see
    /// [`crate::fuzzy`]).
    pub no_fuzzy: bool,
    /// Among results that match about as well, list those first that were
    /// opened before (see [`crate::usage`]). Only where results are ordered
    /// by relevance.
    pub favor_used: bool,
}

/// Where a text term is allowed to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// File name or content, depending on the search mode.
    Any,
    /// File name only.
    Name,
    /// Anywhere in the full path.
    Path,
    /// File content only.
    Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Range<T> {
    /// Inclusive lower bound.
    pub min: Option<T>,
    /// Inclusive upper bound.
    pub max: Option<T>,
}

impl<T: PartialOrd + Copy> Range<T> {
    pub fn contains(&self, v: T) -> bool {
        self.min.is_none_or(|m| v >= m) && self.max.is_none_or(|m| v <= m)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AtomKind {
    Text {
        text: String,
        scope: Scope,
        /// Written in double quotes: match exactly as typed (a phrase).
        quoted: bool,
        /// The closing quote has not been typed yet.
        open_quote: bool,
    },
    /// `*` and `?` wildcards, matched against a whole word or the whole
    /// file name.
    Glob {
        pattern: String,
        scope: Scope,
    },
    Regex {
        pattern: String,
        scope: Scope,
    },
    /// Lower-case extensions without the dot.
    Ext(Vec<String>),
    Type(Vec<Category>),
    /// Size in bytes.
    Size(Range<u64>),
    /// Modification time, nanoseconds since the Unix epoch.
    Modified(Range<i64>),
    IsDir(bool),
    /// A filter that could not be understood: matches nothing.
    Never,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Atom {
    pub negated: bool,
    pub kind: AtomKind,
}

/// Alternatives: the group matches if any atom matches.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Group {
    pub alts: Vec<Atom>,
}

/// A parsed query: all groups must match.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Query {
    pub groups: Vec<Group>,
    pub warnings: Vec<String>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn atoms(&self) -> impl Iterator<Item = &Atom> {
        self.groups.iter().flat_map(|g| g.alts.iter())
    }
}

/// The current time, needed to resolve relative dates such as `today`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    /// Seconds since the Unix epoch (UTC).
    pub unix_secs: i64,
    /// Local time zone offset from UTC, in seconds.
    pub offset_secs: i32,
}

impl Now {
    pub fn system() -> Now {
        let now = chrono::Local::now();
        Now {
            unix_secs: now.timestamp(),
            offset_secs: chrono::Offset::fix(now.offset()).local_minus_utc(),
        }
    }
}

const NS: i64 = 1_000_000_000;
const DAY: i64 = 86_400;

/// Parse a query string.
pub fn parse(input: &str, options: &SearchOptions, now: Now) -> Query {
    let mut query = Query::default();
    let input = input.trim();
    if input.is_empty() {
        return query;
    }
    if options.regex {
        query.groups.push(Group {
            alts: vec![Atom {
                negated: false,
                kind: AtomKind::Regex {
                    pattern: input.to_string(),
                    scope: Scope::Any,
                },
            }],
        });
        return query;
    }
    let mut pending_or = false;
    for word in split_words(input) {
        match word {
            Word::Or => {
                pending_or = !query.groups.is_empty();
            }
            Word::Text(raw) => {
                let (atom, extra) = parse_atom(&raw, now, &mut query.warnings);
                let Some(atom) = atom else { continue };
                if pending_or {
                    query.groups.last_mut().unwrap().alts.push(atom);
                } else {
                    query.groups.push(Group { alts: vec![atom] });
                }
                pending_or = false;
                if let Some(extra) = extra {
                    query.groups.push(Group { alts: vec![extra] });
                }
            }
        }
    }
    query
}

enum Word {
    Text(RawWord),
    Or,
}

/// One whitespace-delimited word of the query, with quote information kept.
#[derive(Debug, Default, Clone)]
struct RawWord {
    /// The characters of the word, quotes removed.
    text: String,
    /// For each char in `text`: was it inside quotes?
    quoted_mask: Vec<bool>,
    /// The word ended inside an unterminated quote.
    open_quote: bool,
    /// The word contained at least one quote character.
    had_quotes: bool,
    /// Byte offset in the input just past the word.
    end: usize,
}

impl RawWord {
    fn push(&mut self, c: char, quoted: bool) {
        self.text.push(c);
        self.quoted_mask.push(quoted);
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty() && !self.had_quotes
    }

    /// Split off the first `n` chars.
    fn skip_chars(&self, n: usize) -> RawWord {
        let byte = self
            .text
            .char_indices()
            .nth(n)
            .map_or(self.text.len(), |(i, _)| i);
        RawWord {
            text: self.text[byte..].to_string(),
            quoted_mask: self.quoted_mask[n.min(self.quoted_mask.len())..].to_vec(),
            open_quote: self.open_quote,
            had_quotes: self.had_quotes,
            end: self.end,
        }
    }

    fn first_unquoted(&self) -> Option<char> {
        match (self.text.chars().next(), self.quoted_mask.first()) {
            (Some(c), Some(false)) => Some(c),
            _ => None,
        }
    }

    fn fully_quoted(&self) -> bool {
        self.had_quotes && self.quoted_mask.iter().all(|q| *q)
    }

    fn has_unquoted(&self, pred: impl Fn(char) -> bool) -> bool {
        self.text
            .chars()
            .zip(&self.quoted_mask)
            .any(|(c, q)| !*q && pred(c))
    }
}

fn split_words(input: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut cur = RawWord::default();
    let mut in_quote = false;
    let flush = |cur: &mut RawWord, words: &mut Vec<Word>, end: usize| {
        if !cur.is_empty() {
            let mut w = std::mem::take(cur);
            w.end = end;
            if w.text == "OR" && !w.had_quotes {
                words.push(Word::Or);
            } else {
                words.push(Word::Text(w));
            }
        }
    };
    for (at, c) in input.char_indices() {
        if in_quote {
            if c == '"' {
                in_quote = false;
            } else {
                cur.push(c, true);
            }
            continue;
        }
        match c {
            '"' => {
                in_quote = true;
                cur.had_quotes = true;
            }
            '|' => {
                flush(&mut cur, &mut words, at);
                words.push(Word::Or);
            }
            c if c.is_whitespace() => flush(&mut cur, &mut words, at),
            c => cur.push(c, false),
        }
    }
    cur.open_quote = in_quote;
    flush(&mut cur, &mut words, input.len());
    words
}

/// A plain search term in a query string: text that is not quoted, not
/// excluded, and neither a wildcard nor the value of a filter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainTerm {
    /// Where the term's text is in the query string.
    pub range: std::ops::Range<usize>,
    pub scope: Scope,
}

/// The plain terms of a query string, in the order they were typed. These
/// are the parts of a query that may be rewritten when a word is corrected.
pub fn plain_terms(input: &str, options: &SearchOptions, now: Now) -> Vec<PlainTerm> {
    let mut terms = Vec::new();
    if options.regex {
        return terms;
    }
    let offset = input.len() - input.trim_start().len();
    let mut warnings = Vec::new();
    for word in split_words(input.trim()) {
        let Word::Text(raw) = word else { continue };
        if raw.had_quotes {
            continue;
        }
        let (atom, extra) = parse_atom(&raw, now, &mut warnings);
        for atom in [atom, extra].into_iter().flatten() {
            let AtomKind::Text { text, scope, .. } = &atom.kind else {
                continue;
            };
            // Without quotes the term's text is the end of the word as typed.
            let end = offset + raw.end;
            if !atom.negated && input[..end].ends_with(text.as_str()) {
                terms.push(PlainTerm {
                    range: end - text.len()..end,
                    scope: *scope,
                });
            }
        }
    }
    terms
}

/// Parse one word into an atom, plus an optional extra atom that must be
/// AND-ed (used by `folder:name`).
fn parse_atom(
    word: &RawWord,
    now: Now,
    warnings: &mut Vec<String>,
) -> (Option<Atom>, Option<Atom>) {
    let mut word = word.clone();
    let mut negated = false;
    if matches!(word.first_unquoted(), Some('-' | '!')) && word.text.chars().count() > 1 {
        negated = true;
        word = word.skip_chars(1);
    }
    // key:value — the key must be unquoted and known.
    let colon = word
        .text
        .char_indices()
        .zip(&word.quoted_mask)
        .find(|((_, c), q)| *c == ':' && !**q)
        .map(|((i, _), _)| i);
    if let Some(colon) = colon {
        let key = word.text[..colon].to_ascii_lowercase();
        let key_chars = word.text[..colon].chars().count();
        let value = word.skip_chars(key_chars + 1);
        if let Some(result) = parse_filter(&key, &value, now, warnings) {
            let (kind, extra) = result;
            return (
                kind.map(|kind| Atom { negated, kind }),
                extra.map(|kind| Atom {
                    negated: false,
                    kind,
                }),
            );
        }
    }
    (
        text_atom(&word, Scope::Any).map(|kind| Atom { negated, kind }),
        None,
    )
}

fn text_atom(word: &RawWord, scope: Scope) -> Option<AtomKind> {
    if word.text.is_empty() {
        return None;
    }
    if !word.fully_quoted() && word.has_unquoted(|c| c == '*' || c == '?') {
        // A lone "*" matches everything and is therefore no constraint.
        if word.text.chars().all(|c| c == '*') {
            return None;
        }
        return Some(AtomKind::Glob {
            pattern: word.text.clone(),
            scope,
        });
    }
    Some(AtomKind::Text {
        text: word.text.clone(),
        scope,
        quoted: word.had_quotes,
        open_quote: word.open_quote,
    })
}

type FilterResult = (Option<AtomKind>, Option<AtomKind>);

/// Returns `None` when `key` is not a filter keyword (the word is then plain
/// text, e.g. `C:\dir` or `http://x`).
fn parse_filter(
    key: &str,
    value: &RawWord,
    now: Now,
    warnings: &mut Vec<String>,
) -> Option<FilterResult> {
    let v = value.text.as_str();
    let one = |kind: AtomKind| Some((Some(kind), None));
    match key {
        "ext" | "extension" => {
            let exts: Vec<String> = v
                .split([',', ';'])
                .map(|e| {
                    e.trim()
                        .trim_start_matches("*.")
                        .trim_start_matches('.')
                        .to_lowercase()
                })
                .filter(|e| !e.is_empty())
                .collect();
            if exts.is_empty() {
                // Still typing "ext:" — no constraint yet.
                return Some((None, None));
            }
            one(AtomKind::Ext(exts))
        }
        "type" | "kind" => {
            if v.is_empty() {
                return Some((None, None));
            }
            let mut cats = Vec::new();
            for part in v.split([',', ';']) {
                match Category::parse(part.trim()) {
                    Some(mut c) => cats.append(&mut c),
                    None => {
                        warnings.push(format!(
                            "Unknown type \u{201c}{part}\u{201d}. Try: doc, pdf, sheet, slides, text, code, image, audio, video, archive, exe, ebook, folder."
                        ));
                        return one(AtomKind::Never);
                    }
                }
            }
            cats.sort_by_key(|c| *c as u8);
            cats.dedup();
            one(AtomKind::Type(cats))
        }
        "name" => Some((text_atom(value, Scope::Name), None)),
        "path" | "in" => Some((text_atom(value, Scope::Path), None)),
        "content" | "contents" | "text" => Some((text_atom(value, Scope::Content), None)),
        "regex" | "re" => {
            if v.is_empty() {
                return Some((None, None));
            }
            one(AtomKind::Regex {
                pattern: v.to_string(),
                scope: Scope::Any,
            })
        }
        "folder" | "folders" | "dir" => {
            Some((Some(AtomKind::IsDir(true)), text_atom(value, Scope::Name)))
        }
        "file" | "files" => Some((Some(AtomKind::IsDir(false)), text_atom(value, Scope::Name))),
        "size" => {
            if v.is_empty() {
                return Some((None, None));
            }
            match parse_size_filter(v) {
                Some(range) => one(AtomKind::Size(range)),
                None => {
                    warnings.push(format!(
                        "Cannot understand size \u{201c}{v}\u{201d}. Examples: size:>10mb, size:1kb..1mb, size:empty."
                    ));
                    one(AtomKind::Never)
                }
            }
        }
        "modified" | "dm" | "date" | "datemodified" => {
            if v.is_empty() {
                return Some((None, None));
            }
            match parse_date_filter(v, now) {
                Some(range) => one(AtomKind::Modified(range)),
                None => {
                    warnings.push(format!(
                        "Cannot understand date \u{201c}{v}\u{201d}. Examples: modified:today, modified:7d, modified:2024-05, modified:>2024-01-01."
                    ));
                    one(AtomKind::Never)
                }
            }
        }
        _ => None,
    }
}

// ------------------------------------------------------------------- sizes

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let value: f64 = num.parse().ok()?;
    let mult: u64 = match unit.trim() {
        "" | "b" | "byte" | "bytes" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return None,
    };
    Some((value * mult as f64).round() as u64)
}

fn parse_size_filter(v: &str) -> Option<Range<u64>> {
    let v = v.trim();
    let range = |min, max| Some(Range { min, max });
    match v.to_ascii_lowercase().as_str() {
        "empty" => return range(Some(0), Some(0)),
        "tiny" => return range(None, Some(10 << 10)),
        "small" => return range(Some((10 << 10) + 1), Some(100 << 10)),
        "medium" => return range(Some((100 << 10) + 1), Some(1 << 20)),
        "large" => return range(Some((1 << 20) + 1), Some(16 << 20)),
        "huge" => return range(Some((16 << 20) + 1), Some(128 << 20)),
        "gigantic" => return range(Some((128 << 20) + 1), None),
        _ => {}
    }
    if let Some((a, b)) = v.split_once("..") {
        let min = if a.is_empty() {
            None
        } else {
            Some(parse_size(a)?)
        };
        let max = if b.is_empty() {
            None
        } else {
            Some(parse_size(b)?)
        };
        return range(min, max);
    }
    if let Some(rest) = v.strip_prefix(">=") {
        return range(Some(parse_size(rest)?), None);
    }
    if let Some(rest) = v.strip_prefix("<=") {
        return range(None, Some(parse_size(rest)?));
    }
    if let Some(rest) = v.strip_prefix('>') {
        return range(Some(parse_size(rest)?.saturating_add(1)), None);
    }
    if let Some(rest) = v.strip_prefix('<') {
        let n = parse_size(rest)?;
        if n == 0 {
            return None;
        }
        return range(None, Some(n - 1));
    }
    let exact = parse_size(v.strip_prefix('=').unwrap_or(v))?;
    range(Some(exact), Some(exact))
}

// ------------------------------------------------------------------- dates

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

/// A calendar period expressed as local days: `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Period {
    start_day: i64,
    end_day: i64,
}

/// Parse an absolute date: `2024`, `2024-05`, `2024-05-17` (also with `/` or
/// `.` separators).
fn parse_absolute(s: &str) -> Option<Period> {
    let parts: Vec<&str> = s.split(['-', '/', '.']).collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    if !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    if parts[0].len() != 4 || !(1601..=9999).contains(&y) {
        return None;
    }
    match parts.len() {
        1 => Some(Period {
            start_day: days_from_civil(y, 1, 1),
            end_day: days_from_civil(y + 1, 1, 1),
        }),
        2 => {
            let m: u32 = parts[1].parse().ok()?;
            if !(1..=12).contains(&m) {
                return None;
            }
            let start = days_from_civil(y, m, 1);
            Some(Period {
                start_day: start,
                end_day: start + days_in_month(y, m) as i64,
            })
        }
        _ => {
            let m: u32 = parts[1].parse().ok()?;
            let d: u32 = parts[2].parse().ok()?;
            if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
                return None;
            }
            let start = days_from_civil(y, m, d);
            Some(Period {
                start_day: start,
                end_day: start + 1,
            })
        }
    }
}

fn parse_named_period(s: &str, today: i64) -> Option<Period> {
    let (y, m, _) = civil_from_days(today);
    // ISO weeks start on Monday; 1970-01-01 was a Thursday.
    let weekday = (today + 3).rem_euclid(7); // 0 = Monday
    let week_start = today - weekday;
    let month_start = days_from_civil(y, m, 1);
    let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let p = |start_day, end_day| Some(Period { start_day, end_day });
    match s {
        "today" => p(today, today + 1),
        "yesterday" => p(today - 1, today),
        "week" | "thisweek" => p(week_start, week_start + 7),
        "lastweek" => p(week_start - 7, week_start),
        "month" | "thismonth" => p(month_start, month_start + days_in_month(y, m) as i64),
        "lastmonth" => p(days_from_civil(py, pm, 1), month_start),
        "year" | "thisyear" => p(days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1)),
        "lastyear" => p(days_from_civil(y - 1, 1, 1), days_from_civil(y, 1, 1)),
        _ => None,
    }
}

/// `7d`, `2w`, `3m`, `1y`, `12h`, `30min`: a duration counted back from now.
fn parse_relative_secs(s: &str) -> Option<i64> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (num, unit) = s.split_at(split);
    let n: i64 = num.parse().ok()?;
    let unit_secs = match unit {
        "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => DAY,
        "w" | "wk" | "week" | "weeks" => 7 * DAY,
        "m" | "mo" | "month" | "months" => 30 * DAY,
        "y" | "yr" | "year" | "years" => 365 * DAY,
        _ => return None,
    };
    n.checked_mul(unit_secs)
}

fn parse_date_filter(v: &str, now: Now) -> Option<Range<i64>> {
    let v = v.trim().to_ascii_lowercase();
    let offset = now.offset_secs as i64;
    let today = (now.unix_secs + offset).div_euclid(DAY);
    // Local day number -> UTC nanoseconds of local midnight.
    let day_ns = |day: i64| (day * DAY - offset).saturating_mul(NS);
    let period = |s: &str| parse_named_period(s, today).or_else(|| parse_absolute(s));
    let range = |min, max| Some(Range { min, max });

    if let Some((a, b)) = v.split_once("..") {
        let min = if a.is_empty() {
            None
        } else {
            Some(day_ns(period(a)?.start_day))
        };
        let max = if b.is_empty() {
            None
        } else {
            Some(day_ns(period(b)?.end_day).saturating_sub(1))
        };
        return range(min, max);
    }
    for (prefix, inclusive) in [(">=", true), ("<=", true), (">", false), ("<", false)] {
        if let Some(rest) = v.strip_prefix(prefix) {
            let newer = prefix.starts_with('>');
            if let Some(secs) = parse_relative_secs(rest) {
                // "<7d": modified less than 7 days ago; ">7d": longer ago.
                let cut = (now.unix_secs - secs).saturating_mul(NS);
                return if newer {
                    range(None, Some(cut))
                } else {
                    range(Some(cut), None)
                };
            }
            let p = period(rest)?;
            return match (newer, inclusive) {
                (true, true) => range(Some(day_ns(p.start_day)), None),
                (true, false) => range(Some(day_ns(p.end_day)), None),
                (false, true) => range(None, Some(day_ns(p.end_day).saturating_sub(1))),
                (false, false) => range(None, Some(day_ns(p.start_day).saturating_sub(1))),
            };
        }
    }
    if let Some(secs) = parse_relative_secs(&v) {
        return range(Some((now.unix_secs - secs).saturating_mul(NS)), None);
    }
    let p = period(v.strip_prefix('=').unwrap_or(&v))?;
    range(
        Some(day_ns(p.start_day)),
        Some(day_ns(p.end_day).saturating_sub(1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2024-05-15 12:00:00 UTC, a Wednesday.
    const NOW: Now = Now {
        unix_secs: 1_715_774_400,
        offset_secs: 0,
    };

    fn p(s: &str) -> Query {
        parse(s, &SearchOptions::default(), NOW)
    }

    fn text(t: &str) -> AtomKind {
        AtomKind::Text {
            text: t.into(),
            scope: Scope::Any,
            quoted: false,
            open_quote: false,
        }
    }

    fn kinds(q: &Query) -> Vec<Vec<(bool, AtomKind)>> {
        q.groups
            .iter()
            .map(|g| g.alts.iter().map(|a| (a.negated, a.kind.clone())).collect())
            .collect()
    }

    #[test]
    fn empty() {
        assert!(p("").is_empty());
        assert!(p("   ").is_empty());
        assert!(p("*").is_empty());
    }

    #[test]
    fn words_are_anded() {
        let q = p("budget  2024");
        assert_eq!(
            kinds(&q),
            [[(false, text("budget"))], [(false, text("2024"))]]
        );
    }

    #[test]
    fn quotes_make_phrases() {
        let q = p(r#""annual report" x"#);
        assert_eq!(
            kinds(&q)[0],
            [(
                false,
                AtomKind::Text {
                    text: "annual report".into(),
                    scope: Scope::Any,
                    quoted: true,
                    open_quote: false
                }
            )]
        );
        // An unterminated quote is still usable while typing.
        let q = p(r#""annual rep"#);
        assert_eq!(
            kinds(&q)[0],
            [(
                false,
                AtomKind::Text {
                    text: "annual rep".into(),
                    scope: Scope::Any,
                    quoted: true,
                    open_quote: true
                }
            )]
        );
    }

    #[test]
    fn or_and_not() {
        let q = p("invoice | receipt -draft !old a OR b");
        assert_eq!(
            kinds(&q),
            [
                vec![(false, text("invoice")), (false, text("receipt"))],
                vec![(true, text("draft"))],
                vec![(true, text("old"))],
                vec![(false, text("a")), (false, text("b"))],
            ]
        );
        // Leading/trailing/double operators are harmless.
        assert_eq!(
            kinds(&p("| a || b |")),
            [vec![(false, text("a")), (false, text("b"))]]
        );
        // A lone dash is literal text.
        assert_eq!(kinds(&p("-")), [[(false, text("-"))]]);
        // "or" in lower case is a word, not an operator.
        assert_eq!(p("a or b").groups.len(), 3);
    }

    #[test]
    fn filters() {
        let q = p("ext:PDF,.docx type:image name:foo path:src content:bar -ext:tmp");
        assert_eq!(
            kinds(&q),
            [
                vec![(false, AtomKind::Ext(vec!["pdf".into(), "docx".into()]))],
                vec![(false, AtomKind::Type(vec![Category::Image]))],
                vec![(
                    false,
                    AtomKind::Text {
                        text: "foo".into(),
                        scope: Scope::Name,
                        quoted: false,
                        open_quote: false
                    }
                )],
                vec![(
                    false,
                    AtomKind::Text {
                        text: "src".into(),
                        scope: Scope::Path,
                        quoted: false,
                        open_quote: false
                    }
                )],
                vec![(
                    false,
                    AtomKind::Text {
                        text: "bar".into(),
                        scope: Scope::Content,
                        quoted: false,
                        open_quote: false
                    }
                )],
                vec![(true, AtomKind::Ext(vec!["tmp".into()]))],
            ]
        );
    }

    #[test]
    fn scoped_phrases_and_incomplete_filters() {
        let q = p(r#"content:"exact phrase" ext: type:"#);
        assert_eq!(q.groups.len(), 1);
        assert_eq!(
            kinds(&q)[0],
            [(
                false,
                AtomKind::Text {
                    text: "exact phrase".into(),
                    scope: Scope::Content,
                    quoted: true,
                    open_quote: false
                }
            )]
        );
    }

    #[test]
    fn unknown_keys_are_text() {
        assert_eq!(kinds(&p(r"C:\Users")), [[(false, text(r"C:\Users"))]]);
        assert_eq!(kinds(&p("http://x.y")), [[(false, text("http://x.y"))]]);
        assert_eq!(kinds(&p("12:30")), [[(false, text("12:30"))]]);
        // A quoted colon never starts a filter.
        let q = p(r#""ext:pdf""#);
        assert!(
            matches!(&q.groups[0].alts[0].kind, AtomKind::Text { text, .. } if text == "ext:pdf")
        );
    }

    #[test]
    fn globs() {
        assert_eq!(
            kinds(&p("*.pdf rep?rt")),
            [
                vec![(
                    false,
                    AtomKind::Glob {
                        pattern: "*.pdf".into(),
                        scope: Scope::Any
                    }
                )],
                vec![(
                    false,
                    AtomKind::Glob {
                        pattern: "rep?rt".into(),
                        scope: Scope::Any
                    }
                )],
            ]
        );
        // Quoted wildcards are literal.
        assert!(matches!(
            &p(r#""what?""#).groups[0].alts[0].kind,
            AtomKind::Text { .. }
        ));
    }

    #[test]
    fn folder_and_file() {
        assert_eq!(kinds(&p("folder:")), [[(false, AtomKind::IsDir(true))]]);
        let q = p("folder:src");
        assert_eq!(q.groups.len(), 2);
        assert_eq!(kinds(&q)[0], [(false, AtomKind::IsDir(true))]);
        assert_eq!(kinds(&p("file:")), [[(false, AtomKind::IsDir(false))]]);
    }

    #[test]
    fn regex_mode_takes_everything() {
        let opts = SearchOptions {
            regex: true,
            ..Default::default()
        };
        let q = parse(r"^IMG_\d+ | x", &opts, NOW);
        assert_eq!(
            kinds(&q),
            [[(
                false,
                AtomKind::Regex {
                    pattern: r"^IMG_\d+ | x".into(),
                    scope: Scope::Any
                }
            )]]
        );
        let q = p(r"regex:^a.*z$");
        assert!(
            matches!(&q.groups[0].alts[0].kind, AtomKind::Regex { pattern, .. } if pattern == "^a.*z$")
        );
    }

    #[test]
    fn sizes() {
        let r = |s: &str| parse_size_filter(s).unwrap();
        assert_eq!(
            r(">10mb"),
            Range {
                min: Some((10 << 20) + 1),
                max: None
            }
        );
        assert_eq!(
            r(">=1k"),
            Range {
                min: Some(1024),
                max: None
            }
        );
        assert_eq!(
            r("<1kb"),
            Range {
                min: None,
                max: Some(1023)
            }
        );
        assert_eq!(
            r("1kb..1mb"),
            Range {
                min: Some(1024),
                max: Some(1 << 20)
            }
        );
        assert_eq!(
            r("..5"),
            Range {
                min: None,
                max: Some(5)
            }
        );
        assert_eq!(
            r("empty"),
            Range {
                min: Some(0),
                max: Some(0)
            }
        );
        assert_eq!(
            r("1.5gb"),
            Range {
                min: Some(1610612736),
                max: Some(1610612736)
            }
        );
        assert!(parse_size_filter("big").is_none());
        assert!(parse_size_filter(">x").is_none());
        let q = p("size:wat");
        assert_eq!(kinds(&q), [[(false, AtomKind::Never)]]);
        assert_eq!(q.warnings.len(), 1);
    }

    #[test]
    fn civil_dates_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2024, 5, 15), 19_858);
        for day in [-800_000, -1, 0, 1, 19_858, 11_016, 2_932_896] {
            let (y, m, d) = civil_from_days(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
        assert_eq!(civil_from_days(19_858), (2024, 5, 15));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2023, 2), 28);
        assert_eq!(days_in_month(2024, 12), 31);
    }

    fn ns(y: i64, m: u32, d: u32) -> i64 {
        days_from_civil(y, m, d) * DAY * NS
    }

    #[test]
    fn dates() {
        let r = |s: &str| parse_date_filter(s, NOW).unwrap();
        assert_eq!(
            r("today"),
            Range {
                min: Some(ns(2024, 5, 15)),
                max: Some(ns(2024, 5, 16) - 1)
            }
        );
        assert_eq!(
            r("yesterday"),
            Range {
                min: Some(ns(2024, 5, 14)),
                max: Some(ns(2024, 5, 15) - 1)
            }
        );
        // Week containing Wed 15 May 2024 starts Monday 13 May.
        assert_eq!(
            r("thisweek"),
            Range {
                min: Some(ns(2024, 5, 13)),
                max: Some(ns(2024, 5, 20) - 1)
            }
        );
        assert_eq!(
            r("lastmonth"),
            Range {
                min: Some(ns(2024, 4, 1)),
                max: Some(ns(2024, 5, 1) - 1)
            }
        );
        assert_eq!(
            r("2023"),
            Range {
                min: Some(ns(2023, 1, 1)),
                max: Some(ns(2024, 1, 1) - 1)
            }
        );
        assert_eq!(
            r("2024-02"),
            Range {
                min: Some(ns(2024, 2, 1)),
                max: Some(ns(2024, 3, 1) - 1)
            }
        );
        assert_eq!(
            r("2024/02/29"),
            Range {
                min: Some(ns(2024, 2, 29)),
                max: Some(ns(2024, 3, 1) - 1)
            }
        );
        assert_eq!(
            r(">2024-01-01"),
            Range {
                min: Some(ns(2024, 1, 2)),
                max: None
            }
        );
        assert_eq!(
            r(">=2024-01-01"),
            Range {
                min: Some(ns(2024, 1, 1)),
                max: None
            }
        );
        assert_eq!(
            r("<2023"),
            Range {
                min: None,
                max: Some(ns(2023, 1, 1) - 1)
            }
        );
        assert_eq!(
            r("2022..2023"),
            Range {
                min: Some(ns(2022, 1, 1)),
                max: Some(ns(2024, 1, 1) - 1)
            }
        );
        assert_eq!(
            r("7d"),
            Range {
                min: Some((NOW.unix_secs - 7 * DAY) * NS),
                max: None
            }
        );
        assert_eq!(
            r("<12h"),
            Range {
                min: Some((NOW.unix_secs - 12 * 3600) * NS),
                max: None
            }
        );
        assert_eq!(
            r(">1y"),
            Range {
                min: None,
                max: Some((NOW.unix_secs - 365 * DAY) * NS)
            }
        );
        assert!(parse_date_filter("2023-02-30", NOW).is_none());
        assert!(parse_date_filter("someday", NOW).is_none());
        assert!(parse_date_filter("24-01-01", NOW).is_none());
    }

    #[test]
    fn dates_before_nanosecond_range_do_not_wrap() {
        // Accepted calendar dates can predate i64 nanoseconds. Turning an
        // exclusive end into an inclusive bound must preserve saturation,
        // rather than panic in debug builds or wrap to i64::MAX in release.
        for value in ["1601", "1601-01-01", "<1601", "<=1601", "..1601"] {
            let range = parse_date_filter(value, NOW).unwrap();
            assert_eq!(range.max, Some(i64::MIN), "{value}");
            assert!(!range.contains(NOW.unix_secs * NS), "{value}");
        }
    }

    #[test]
    fn dates_respect_time_zone() {
        // 2024-05-15 23:30 UTC is already the 16th at UTC+2.
        let now = Now {
            unix_secs: days_from_civil(2024, 5, 15) * DAY + 23 * 3600 + 1800,
            offset_secs: 2 * 3600,
        };
        let r = parse_date_filter("today", now).unwrap();
        let local_midnight_utc = (days_from_civil(2024, 5, 16) * DAY - 2 * 3600) * NS;
        assert_eq!(r.min, Some(local_midnight_utc));
        assert_eq!(r.max, Some(local_midnight_utc + DAY * NS - 1));
    }

    #[test]
    fn plain_terms_are_located_in_the_query_text() {
        let found = |input: &str| -> Vec<(String, Scope)> {
            plain_terms(input, &SearchOptions::default(), NOW)
                .into_iter()
                .map(|term| (input[term.range].to_string(), term.scope))
                .collect()
        };
        let any = |t: &str| (t.to_string(), Scope::Any);
        assert_eq!(
            found("  budget  report-2024 "),
            [any("budget"), any("report-2024")]
        );
        // Quoted, excluded, wildcard and filter words are not plain terms.
        assert_eq!(
            found(r#""annual report" tax -draft !old *.pdf ext:pdf size:>1mb x"#),
            [any("tax"), any("x")]
        );
        assert_eq!(found(r#"ann"ual" re"port"#), []);
        // Alternatives, with either spelling of "or".
        assert_eq!(
            found("invoice|receipt OR bill"),
            [any("invoice"), any("receipt"), any("bill")]
        );
        // Terms restricted to one place keep their restriction.
        assert_eq!(
            found("name:budget content:plan folder:src file:"),
            [
                ("budget".to_string(), Scope::Name),
                ("plan".to_string(), Scope::Content),
                ("src".to_string(), Scope::Name),
            ]
        );
        // Not a filter: the whole word is text.
        assert_eq!(
            found("C:\\dir caf\u{e9}:x"),
            [any("C:\\dir"), any("caf\u{e9}:x")]
        );
        // A regular expression has no terms.
        let regex = SearchOptions {
            regex: true,
            ..Default::default()
        };
        assert!(plain_terms("budget report", &regex, NOW).is_empty());
    }

    #[test]
    fn type_filter_reports_unknown_values() {
        let q = p("type:spaceship");
        assert_eq!(kinds(&q), [[(false, AtomKind::Never)]]);
        assert!(q.warnings[0].contains("spaceship"));
        let q = p("type:pdf,image");
        assert_eq!(
            kinds(&q),
            [[(false, AtomKind::Type(vec![Category::Pdf, Category::Image]))]]
        );
    }
}
