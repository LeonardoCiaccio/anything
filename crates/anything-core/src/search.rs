//! Unified search over file names and file contents.
//!
//! A search runs two sides and merges them:
//!
//! * the **name side** evaluates the query against the in-memory file table
//!   (see [`crate::matcher`]);
//! * the **content side** asks the full-text index (see [`crate::content`])
//!   and filters its hits through the query's metadata constraints.
//!
//! Name matches rank above content-only matches; within each class results
//! are ordered by match quality, then by modification time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::content::{ContentError, ContentIndex, ContentPlan};
use crate::matcher::{EntryExpr, Side};
use crate::query::{parse, AtomKind, Now, Query, Scope, SearchMode, SearchOptions};
use crate::table::FileTable;
use crate::text::fold_char;
use crate::textmatch::{make_snippet, merge_ranges, Snippet};

/// Result ordering.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, Hash)]
pub enum SortKey {
    /// Best match first.
    #[default]
    Relevance,
    Name,
    Path,
    Size,
    Modified,
    /// File extension.
    Type,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SearchRequest {
    pub text: String,
    pub options: SearchOptions,
    pub sort: SortKey,
    /// Reverse the natural order of `sort` (natural: best match first for
    /// relevance, A→Z for text columns, smallest/oldest first otherwise).
    pub reverse: bool,
}

/// The query matched the file's name or path.
pub const HIT_NAME: u8 = 1;
/// The query matched the file's content.
pub const HIT_CONTENT: u8 = 2;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Hit {
    /// Stable entry id (see [`FileTable::index_of_id`]).
    pub id: u64,
    pub score: f32,
    /// Combination of [`HIT_NAME`] and [`HIT_CONTENT`].
    pub flags: u8,
}

impl Hit {
    pub fn name_match(&self) -> bool {
        self.flags & HIT_NAME != 0
    }

    pub fn content_match(&self) -> bool {
        self.flags & HIT_CONTENT != 0
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    /// All matches, in the requested order.
    pub hits: Vec<Hit>,
    /// Number of hits matching by name / by content (a hit can be both).
    pub name_hits: usize,
    pub content_hits: usize,
    /// Problems with the query worth showing to the user.
    pub warnings: Vec<String>,
    /// Content patterns of the query, for snippets and highlighting.
    pub plan: Arc<ContentPlan>,
    /// Terms matched against file names, for highlighting.
    pub name_terms: Vec<String>,
    pub elapsed: Duration,
}

#[derive(Debug)]
pub enum SearchError {
    Cancelled,
    Content(ContentError),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::Cancelled => write!(f, "search cancelled"),
            SearchError::Content(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SearchError {}

impl From<ContentError> for SearchError {
    fn from(e: ContentError) -> Self {
        match e {
            ContentError::Cancelled => SearchError::Cancelled,
            other => SearchError::Content(other),
        }
    }
}

/// Score offset that keeps every name match above every content-only match.
const NAME_BASE_SCORE: f32 = 1000.0;

struct Merged {
    index: u32,
    score: f32,
    flags: u8,
}

/// Run a search. `content` is `None` when no content index is available.
pub fn search(
    table: &FileTable,
    content: Option<&ContentIndex>,
    request: &SearchRequest,
    now: Now,
    cancel: &AtomicBool,
) -> Result<SearchResults, SearchError> {
    let started = Instant::now();
    let options = &request.options;
    let query = parse(&request.text, options, now);
    let now_ns = now.unix_secs.saturating_mul(1_000_000_000);
    let cancelled = || cancel.load(Ordering::Relaxed);

    let mut warnings = query.warnings.clone();
    let mut warn = |new: &[String]| {
        for w in new {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    };

    // Name side.
    let name_expr = EntryExpr::compile(&query, options, table, Side::Names, now_ns);
    warn(&name_expr.warnings);
    let mut name_hits = name_expr.run(table, cancel);
    if cancelled() {
        return Err(SearchError::Cancelled);
    }

    // Content side.
    let plan = ContentPlan::compile(&query, options);
    warn(&plan.warnings);
    let mut content_hits = Vec::new();
    if let Some(content) = content {
        if plan.has_positive() {
            let filter = EntryExpr::compile(&query, options, table, Side::ContentFilter, now_ns);
            if !filter.is_impossible() {
                let trivial = filter.is_trivial();
                content_hits = content.search(
                    &plan,
                    |id| {
                        let index = table.index_of_id(id)?;
                        (trivial || filter.eval(table, index).is_some()).then_some(index)
                    },
                    cancel,
                )?;
            }
        }
        if !plan.excluded.is_empty() && !name_hits.is_empty() {
            // `-term` also hides files whose *content* has the term.
            let mut excluded = content.excluded_ids(&plan, cancel)?;
            if !excluded.is_empty() {
                excluded.sort_unstable();
                name_hits.retain(|hit| excluded.binary_search(&table.id(hit.index)).is_err());
            }
        }
    }
    if cancelled() {
        return Err(SearchError::Cancelled);
    }

    // Merge both sides by table index.
    content_hits.par_sort_unstable_by_key(|hit| hit.index);
    content_hits.dedup_by_key(|hit| hit.index);
    let name_count = name_hits.len();
    let content_count = content_hits.len();
    let mut merged: Vec<Merged> = Vec::with_capacity(name_count + content_count);
    {
        let mut names = name_hits.iter().peekable();
        let mut contents = content_hits.iter().peekable();
        loop {
            let pick_name = match (names.peek(), contents.peek()) {
                (Some(n), Some(c)) => {
                    if n.index == c.index {
                        merged.push(Merged {
                            index: n.index,
                            score: NAME_BASE_SCORE + n.score + c.score.min(100.0),
                            flags: HIT_NAME | HIT_CONTENT,
                        });
                        names.next();
                        contents.next();
                        continue;
                    }
                    n.index < c.index
                }
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if pick_name {
                let n = names.next().unwrap();
                merged.push(Merged {
                    index: n.index,
                    score: NAME_BASE_SCORE + n.score,
                    flags: HIT_NAME,
                });
            } else {
                let c = contents.next().unwrap();
                merged.push(Merged {
                    index: c.index,
                    score: c.score.min(NAME_BASE_SCORE - 1.0),
                    flags: HIT_CONTENT,
                });
            }
        }
    }
    drop(name_hits);
    drop(content_hits);

    sort_hits(table, &mut merged, request.sort, request.reverse);
    if cancelled() {
        return Err(SearchError::Cancelled);
    }

    let hits = merged
        .iter()
        .map(|m| Hit {
            id: table.id(m.index),
            score: m.score,
            flags: m.flags,
        })
        .collect();
    Ok(SearchResults {
        hits,
        name_hits: name_count,
        content_hits: content_count,
        warnings,
        plan: Arc::new(plan),
        name_terms: name_terms(&query, options),
        elapsed: started.elapsed(),
    })
}

fn sort_hits(table: &FileTable, hits: &mut [Merged], key: SortKey, reverse: bool) {
    use std::cmp::Ordering as O;
    let by_name = |a: &Merged, b: &Merged| {
        table
            .key(a.index)
            .cmp(table.key(b.index))
            .then_with(|| table.name(a.index).cmp(table.name(b.index)))
    };
    let by_path = |a: &Merged, b: &Merged| {
        let (da, db) = (table.parent(a.index), table.parent(b.index));
        if da == db {
            O::Equal
        } else {
            let dirs = table.dirs();
            dirs[da as usize].key.cmp(&dirs[db as usize].key)
        }
    };
    let compare = |a: &Merged, b: &Merged| -> O {
        let primary = match key {
            SortKey::Relevance => b
                .score
                .total_cmp(&a.score)
                .then_with(|| table.mtime(b.index).cmp(&table.mtime(a.index))),
            SortKey::Name => by_name(a, b),
            SortKey::Path => by_path(a, b),
            SortKey::Size => table
                .is_dir(b.index)
                .cmp(&table.is_dir(a.index))
                .then_with(|| table.size(a.index).cmp(&table.size(b.index))),
            SortKey::Modified => table.mtime(a.index).cmp(&table.mtime(b.index)),
            SortKey::Type => table
                .is_dir(b.index)
                .cmp(&table.is_dir(a.index))
                .then_with(|| table.ext_str(a.index).cmp(table.ext_str(b.index))),
        };
        let primary = if reverse { primary.reverse() } else { primary };
        // Deterministic tie-breaks, independent of the direction.
        primary
            .then_with(|| by_name(a, b))
            .then_with(|| by_path(a, b))
            .then_with(|| a.index.cmp(&b.index))
    };
    hits.par_sort_unstable_by(compare);
}

/// The terms of a query that are matched against file names.
fn name_terms(query: &Query, options: &SearchOptions) -> Vec<String> {
    let default_scope = match options.mode {
        SearchMode::All => Scope::Any,
        SearchMode::Names => Scope::Name,
        SearchMode::Contents => Scope::Content,
    };
    let mut terms: Vec<String> = Vec::new();
    for atom in query.atoms().filter(|a| !a.negated) {
        if let AtomKind::Text { text, scope, .. } = &atom.kind {
            let scope = if *scope == Scope::Any {
                default_scope
            } else {
                *scope
            };
            if scope != Scope::Content && !text.is_empty() && !terms.contains(text) {
                terms.push(text.clone());
            }
        }
    }
    terms
}

/// Byte ranges of `name` matching any of `terms`, ignoring case and accents
/// (or exactly, with `match_case`). Sorted and disjoint.
pub fn highlight_name(name: &str, terms: &[String], match_case: bool) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    if terms.is_empty() {
        return ranges;
    }
    if match_case {
        for term in terms.iter().filter(|t| !t.is_empty()) {
            ranges.extend(
                name.match_indices(term.as_str())
                    .map(|(i, m)| (i, i + m.len())),
            );
        }
    } else {
        // Fold the name, remembering which original character produced each
        // folded byte.
        let mut folded = String::with_capacity(name.len());
        let mut origin: Vec<(u32, u32)> = Vec::with_capacity(name.len());
        for (pos, c) in name.char_indices() {
            let before = folded.len();
            fold_char(c, &mut folded);
            let span = (pos as u32, (pos + c.len_utf8()) as u32);
            origin.extend(std::iter::repeat_n(span, folded.len() - before));
        }
        let mut needle = String::new();
        for term in terms {
            needle.clear();
            for c in term.chars() {
                fold_char(c, &mut needle);
            }
            if needle.is_empty() {
                continue;
            }
            for pos in memchr::memmem::find_iter(folded.as_bytes(), needle.as_bytes()) {
                let start = origin[pos].0 as usize;
                let end = origin[pos + needle.len() - 1].1 as usize;
                ranges.push((start, end));
            }
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// A one-line excerpt of a document showing where the query matched.
/// `None` when the document has no indexed text.
pub fn snippet(
    content: &ContentIndex,
    plan: &ContentPlan,
    id: u64,
    max_bytes: usize,
) -> Result<Option<Snippet>, ContentError> {
    let Some(text) = content.text(id)? else {
        return Ok(None);
    };
    let matches = plan.matcher.find(&text, 64);
    Ok(Some(make_snippet(&text, &matches, max_bytes)))
}

/// The text of a document with all query matches located.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    /// Byte ranges of `text` to highlight; sorted and disjoint.
    pub highlights: Vec<(usize, usize)>,
    /// The document was longer than the requested maximum.
    pub truncated: bool,
}

/// Load a document's text (at most `max_bytes`) and locate up to
/// `max_matches` query matches in it.
pub fn preview(
    content: &ContentIndex,
    plan: &ContentPlan,
    id: u64,
    max_bytes: usize,
    max_matches: usize,
) -> Result<Option<Preview>, ContentError> {
    let Some(mut text) = content.text(id)? else {
        return Ok(None);
    };
    let truncated = text.len() > max_bytes;
    if truncated {
        let mut cut = max_bytes;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    let highlights = merge_ranges(&plan.matcher.find(&text, max_matches));
    Ok(Some(Preview {
        text,
        highlights,
        truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filetypes::ContentKind;
    use crate::table::{ContentState, Meta};

    const NOW: Now = Now {
        unix_secs: 1_715_774_400,
        offset_secs: 0,
    };
    const NOW_NS: i64 = 1_715_774_400 * 1_000_000_000;
    const DAY_NS: i64 = 86_400 * 1_000_000_000;

    fn sep(s: &str) -> String {
        s.replace('/', std::path::MAIN_SEPARATOR_STR)
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        table: FileTable,
        content: ContentIndex,
    }

    /// (path, size, age in days, text)
    const FILES: &[(&str, u64, i64, Option<&str>)] = &[
        (
            "Taxes/return-2023.pdf",
            5000,
            400,
            Some("Tax return for 2023. Total income 50000."),
        ),
        (
            "Taxes/notes.txt",
            100,
            3,
            Some("Remember to file the report before April."),
        ),
        (
            "Work/Report Final.docx",
            20000,
            1,
            Some("Quarterly report. Revenue is up. Final version."),
        ),
        (
            "Work/report-draft.docx",
            15000,
            10,
            Some("Quarterly report. DRAFT - do not distribute."),
        ),
        (
            "Work/Budget.xlsx",
            9000,
            40,
            Some("Budget\nRent 1200\nReport costs 300"),
        ),
        (
            "Work/meeting.txt",
            300,
            2,
            Some("Agenda: budget review, hiring, quarterly numbers."),
        ),
        ("Photos/report.png", 500000, 5, None),
        ("Photos/IMG_0001.jpg", 3000000, 500, None),
        (
            "src/main.rs",
            800,
            2,
            Some("fn main() { println!(\"hello world\"); }"),
        ),
        ("empty.txt", 0, 0, Some("")),
    ];

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let content = ContentIndex::open(&tmp.path().join("content")).unwrap();
        content.begin_write(1, 32 << 20).unwrap();
        let mut table = FileTable::new();
        let root = table.ensure_root(&sep("/r"));
        let mut dropped = Vec::new();
        for (path, size, age, text) in FILES {
            let parts: Vec<&str> = path.split('/').collect();
            let mut dir = root;
            for (i, part) in parts.iter().enumerate() {
                let last = i + 1 == parts.len();
                let meta = if last {
                    Meta {
                        is_dir: false,
                        size: *size,
                        mtime: NOW_NS - age * DAY_NS,
                        kind: text.map(|_| ContentKind::Text),
                    }
                } else {
                    Meta {
                        is_dir: true,
                        size: 0,
                        mtime: NOW_NS - 1000 * DAY_NS,
                        kind: None,
                    }
                };
                let up = table.upsert(dir, part, meta, &mut dropped);
                if !last {
                    dir = table.dir_of_entry(up.index).unwrap();
                } else if let Some(text) = text {
                    content
                        .add(table.id(up.index), part, table.dir_path(up.index), text)
                        .unwrap();
                    table.set_content_state(up.index, ContentState::Indexed);
                }
            }
        }
        content.commit().unwrap();
        Fixture {
            _tmp: tmp,
            table,
            content,
        }
    }

    impl Fixture {
        fn run(&self, request: &SearchRequest) -> SearchResults {
            let cancel = AtomicBool::new(false);
            search(&self.table, Some(&self.content), request, NOW, &cancel).unwrap()
        }

        fn names_of(&self, results: &SearchResults) -> Vec<String> {
            results
                .hits
                .iter()
                .map(|h| {
                    let idx = self.table.index_of_id(h.id).unwrap();
                    self.table.name(idx).to_string()
                })
                .collect()
        }

        fn find(&self, text: &str) -> Vec<String> {
            self.find_mode(text, SearchMode::All)
        }

        fn find_mode(&self, text: &str, mode: SearchMode) -> Vec<String> {
            let request = SearchRequest {
                text: text.into(),
                options: SearchOptions {
                    mode,
                    ..Default::default()
                },
                ..Default::default()
            };
            self.names_of(&self.run(&request))
        }
    }

    #[test]
    fn name_matches_rank_above_content_matches() {
        let f = fixture();
        let request = SearchRequest {
            text: "report".into(),
            ..Default::default()
        };
        let results = f.run(&request);
        let names = f.names_of(&results);
        // Name matches first: the exact name, then prefixes by recency.
        assert_eq!(
            &names[..3],
            ["report.png", "Report Final.docx", "report-draft.docx"]
        );
        // Content-only matches follow, by text relevance.
        let mut rest = names[3..].to_vec();
        rest.sort();
        assert_eq!(rest, ["Budget.xlsx", "notes.txt"]);
        assert_eq!(results.name_hits, 3);
        assert_eq!(results.content_hits, 4);
        assert!(results.hits[0].name_match() && !results.hits[0].content_match());
        assert!(results.hits[1].name_match() && results.hits[1].content_match());
        assert!(!results.hits[3].name_match() && results.hits[3].content_match());
        assert_eq!(results.name_terms, ["report"]);
    }

    #[test]
    fn modes() {
        let f = fixture();
        assert_eq!(f.find_mode("budget", SearchMode::Names), ["Budget.xlsx"]);
        let mut by_content = f.find_mode("budget", SearchMode::Contents);
        by_content.sort();
        assert_eq!(by_content, ["Budget.xlsx", "meeting.txt"]);
        assert_eq!(f.find("budget"), ["Budget.xlsx", "meeting.txt"]);
        assert_eq!(f.find("name:budget"), ["Budget.xlsx"]);
        assert_eq!(f.find("content:hiring"), ["meeting.txt"]);
    }

    #[test]
    fn filters_apply_to_both_sides() {
        let f = fixture();
        assert_eq!(
            f.find("report ext:docx"),
            ["Report Final.docx", "report-draft.docx"]
        );
        assert_eq!(f.find("report ext:txt"), ["notes.txt"]);
        assert_eq!(f.find("report size:>400kb"), ["report.png"]);
        assert_eq!(
            f.find("quarterly path:work modified:5d"),
            ["meeting.txt", "Report Final.docx"]
        );
        assert_eq!(f.find("quarterly type:text"), ["meeting.txt"]);
        assert_eq!(f.find("report folder:"), Vec::<String>::new());
    }

    #[test]
    fn negation_covers_names_and_contents() {
        let f = fixture();
        // "draft" is in the name of one file and the text of the same one.
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        assert_eq!(
            sorted(f.find("report -draft")),
            [
                "Budget.xlsx",
                "Report Final.docx",
                "notes.txt",
                "report.png"
            ]
        );
        // "revenue" occurs only in the *text* of Report Final.docx: the
        // file is excluded although it matches by name.
        assert_eq!(
            sorted(f.find("report -revenue")),
            [
                "Budget.xlsx",
                "notes.txt",
                "report-draft.docx",
                "report.png"
            ]
        );
    }

    #[test]
    fn terms_spread_over_folder_name_and_text() {
        let f = fixture();
        assert_eq!(f.find("taxes income"), ["return-2023.pdf"]);
        assert_eq!(f.find("budget rent"), ["Budget.xlsx"]);
        assert_eq!(f.find("work quarterly final"), ["Report Final.docx"]);
    }

    #[test]
    fn empty_query_lists_everything_newest_first() {
        let f = fixture();
        let all = f.find("");
        assert_eq!(all.len(), f.table.live_count());
        assert_eq!(&all[..3], ["empty.txt", "Report Final.docx", "main.rs"]);
    }

    #[test]
    fn sorting() {
        let f = fixture();
        let sorted = |sort: SortKey, reverse: bool| {
            let request = SearchRequest {
                text: "file: ext:docx;txt;rs".into(),
                sort,
                reverse,
                ..Default::default()
            };
            f.names_of(&f.run(&request))
        };
        assert_eq!(
            sorted(SortKey::Name, false),
            [
                "empty.txt",
                "main.rs",
                "meeting.txt",
                "notes.txt",
                "Report Final.docx",
                "report-draft.docx"
            ]
        );
        assert_eq!(sorted(SortKey::Name, true)[0], "report-draft.docx");
        assert_eq!(sorted(SortKey::Size, false)[0], "empty.txt");
        assert_eq!(sorted(SortKey::Size, true)[0], "Report Final.docx");
        assert_eq!(sorted(SortKey::Modified, true)[0], "empty.txt");
        assert_eq!(sorted(SortKey::Modified, false)[0], "report-draft.docx");
        assert_eq!(sorted(SortKey::Type, false)[0], "Report Final.docx");
        assert_eq!(
            sorted(SortKey::Path, false),
            [
                "empty.txt",
                "main.rs",
                "notes.txt",
                "meeting.txt",
                "Report Final.docx",
                "report-draft.docx"
            ]
        );
    }

    #[test]
    fn stale_content_hits_are_dropped() {
        let mut f = fixture();
        let idx = f.table.find_path(&sep("/r/Taxes/notes.txt")).unwrap();
        f.table.remove(idx, &mut Vec::new());
        // The document is still in the content index but no longer in the table.
        assert_eq!(
            f.find_mode("april", SearchMode::Contents),
            Vec::<String>::new()
        );
    }

    #[test]
    fn works_without_content_index() {
        let f = fixture();
        let cancel = AtomicBool::new(false);
        let request = SearchRequest {
            text: "report".into(),
            ..Default::default()
        };
        let results = search(&f.table, None, &request, NOW, &cancel).unwrap();
        assert_eq!(results.hits.len(), 3);
        assert_eq!(results.content_hits, 0);
    }

    #[test]
    fn cancellation() {
        let f = fixture();
        let cancel = AtomicBool::new(true);
        let request = SearchRequest {
            text: "report".into(),
            ..Default::default()
        };
        assert!(matches!(
            search(&f.table, Some(&f.content), &request, NOW, &cancel),
            Err(SearchError::Cancelled)
        ));
    }

    #[test]
    fn warnings_are_collected_once() {
        let f = fixture();
        let request = SearchRequest {
            text: "regex:(oops".into(),
            ..Default::default()
        };
        let results = f.run(&request);
        assert!(results.hits.is_empty());
        assert_eq!(results.warnings.len(), 1, "{:?}", results.warnings);
    }

    #[test]
    fn snippets_and_previews() {
        let f = fixture();
        let request = SearchRequest {
            text: "quarterly reven".into(),
            ..Default::default()
        };
        let results = f.run(&request);
        assert_eq!(f.names_of(&results), ["Report Final.docx"]);
        let id = results.hits[0].id;
        let s = snippet(&f.content, &results.plan, id, 200)
            .unwrap()
            .unwrap();
        let marked: Vec<&str> = s.highlights.iter().map(|&(a, b)| &s.text[a..b]).collect();
        assert_eq!(marked, ["Quarterly", "Revenue"]);
        let p = preview(&f.content, &results.plan, id, 20, 100)
            .unwrap()
            .unwrap();
        assert!(p.truncated);
        assert_eq!(p.text, "Quarterly report. Re");
        assert_eq!(p.highlights, [(0, 9)]);
        // Files without indexed text have no snippet.
        let mut table = f.table;
        let png = table.find_path(&sep("/r/Photos/report.png")).unwrap();
        let png = table.id(png);
        assert_eq!(snippet(&f.content, &results.plan, png, 200).unwrap(), None);
    }

    #[test]
    fn name_highlighting() {
        let terms = vec!["resume".to_string(), "2023".to_string()];
        let name = "Résumé-2023 (resume).PDF";
        let ranges = highlight_name(name, &terms, false);
        let marked: Vec<&str> = ranges.iter().map(|&(a, b)| &name[a..b]).collect();
        assert_eq!(marked, ["Résumé", "2023", "resume"]);
        let ranges = highlight_name(name, &terms, true);
        let marked: Vec<&str> = ranges.iter().map(|&(a, b)| &name[a..b]).collect();
        assert_eq!(marked, ["2023", "resume"]);
        // Folding that changes lengths: ß → ss.
        let name = "Straße.txt";
        let ranges = highlight_name(name, &["strasse".to_string()], false);
        assert_eq!(&name[ranges[0].0..ranges[0].1], "Straße");
        let ranges = highlight_name(name, &["ss".to_string()], false);
        assert_eq!(&name[ranges[0].0..ranges[0].1], "ß");
        assert!(highlight_name(name, &[], false).is_empty());
        // Overlapping terms merge.
        let ranges = highlight_name("abcdef", &["abcd".to_string(), "cdef".to_string()], false);
        assert_eq!(ranges, [(0, 6)]);
    }
}
