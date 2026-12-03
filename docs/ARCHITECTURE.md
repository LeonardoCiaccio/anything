# How Anything is built

This document describes the design for people who want to change the code.
Each module also starts with a comment that explains it in more detail.

## Overview

```
crates/anything-core   the engine (a library, no user interface)
crates/anything-cli    anything-cli, a command line front end
crates/anything-gui    anything, the desktop window (egui / eframe)
```

Both programs are thin layers over `anything_core::engine::Engine`.

```
 walker threads ──listings──▶ ┌─────────────┐ ──jobs──▶ extraction threads
 file watcher ────events────▶ │ coordinator │ ◀─texts── (worker processes)
 window / CLI ───commands───▶ └─────────────┘
                                │        │
                         file table   content index
                                │        │
                             searches (any thread)
```

## Two indexes

### The file table (`table.rs`, `matcher.rs`)

Every file and folder under the indexed folders is a row in an in-memory
table laid out as a struct of arrays. Two byte arenas hold all names end to
end: one exactly as on disk, one *folded* (lower case, accents removed).

A name search is a SIMD substring scan (`memchr::memmem`) over the folded
arena, in parallel over fixed-size chunks; hits are mapped back to rows
through the offset arrays. There is no per-file allocation and no pointer
chasing, which is why substring, wildcard and regular-expression searches
over all names take milliseconds. Filters (extension, type, size, date) are
cheap per-row checks.

Rows have a stable, increasing id. Deleting sets a tombstone; compaction
keeps the order, so id lookups stay a binary search. The table is saved to
`files.bin` with a checksum and loaded in one read at start-up.

### The content index (`content.rs`, `tokenizer.rs`)

Document text is indexed with [tantivy]. A document has the fields `id`
(the table row id), `name`, `path` and `body`; the body is tokenised with
positions (for phrases) and stored LZ4-compressed (for snippets, previews
and for verifying case-sensitive and regular-expression searches).

The tokenizer splits on anything that is not a letter or digit, folds case
and accents, indexes CJK characters one by one (so CJK queries become phrase
queries), and truncates very long tokens. Because people search while they
type, words match by prefix unless whole-word matching is requested.

[tantivy]: https://github.com/quickwit-oss/tantivy

### Searching both (`query.rs`, `search.rs`, `textmatch.rs`)

`query.rs` parses the search box text. Parsing never fails: whatever is not
recognised as syntax is searched for literally, and problems worth
mentioning are returned as warnings.

`search.rs` runs the name side against the table and the content side
against tantivy, applies the query's filters to both, and merges the
results: name matches rank above content-only matches; within each group
results are ordered by match quality and then by modification time.

`textmatch.rs` answers "where in this text": it produces the snippets in the
result list and the highlight ranges in the preview.

### Misspelt words (`fuzzy.rs`)

Typo tolerance is built so that it costs nothing when a search succeeds.
Only a search without results is examined: each plain word of the query is
looked up on its own, and a word that matches nothing is replaced by the
nearest words that exist. "Nearest" is the Damerau–Levenshtein distance,
computed by a small automaton (`levenshtein_automata`) that is run in two
places: along the term dictionary of the content index, which visits only
the terms that can still match, and over the words of all file names in the
table, in parallel. Candidates at the smallest distance are ranked by how
often they occur, and rare ones next to a common one are dropped, because
they are mostly misspellings themselves. The query is rewritten with the
replacements as alternatives and run again; the result says what was
replaced, and highlighting follows the corrected words automatically.

If that finds nothing, a second attempt also replaces words that do exist
but are rare next to a far more common near word — a misspelling that
somebody else made in a document.

The same test gives "did you mean": after a search with few results, the
interface asks `Engine::suggest` on the search thread, once the results are
already on screen. A suggestion is only made if the other spelling, searched
for with the rest of the query unchanged, finds more. `query::plain_terms`
reports where the plain terms are in the query string, so the suggestion is
the user's own text with just those words replaced.

## Keeping the index current (`engine.rs`, `walk.rs`, `watch.rs`)

One coordinator thread owns all index changes and is driven by channels.

1. **Scan.** Walker threads list directories in parallel. The coordinator
   compares each listing with the table: new rows are added, vanished ones
   removed, and files whose size or modification time changed are marked
   *pending*.
2. **Extract.** Pending files are handed to a pool of extraction threads
   through a bounded queue. Each result is added to the content index; rows
   are marked *indexed* only after the commit that contains their text.
3. **Watch.** File system notifications (inotify, ReadDirectoryChangesW,
   FSEvents via the `notify` crate) are debounced and turned into small
   re-listings of the affected directories. On Linux, watches are placed
   per directory as the scanner visits them; when the kernel's limit is
   reached, the remainder is covered by periodic re-scans.

A file is considered changed when its size or modification time differs, so
a re-scan of an unchanged tree does no reading at all.

### Crash consistency

Row ids tie the two stores together, so the order of writes matters:

1. the table is saved before a content commit whenever rows were created
   since the last save, so an id in the content index is never reused;
2. a row is marked indexed only after the commit that contains its text;
3. at start-up, documents without a row are dropped and rows whose document
   is missing are queued again.

Killing the program at any point therefore loses at most the work since the
last commit, never the index.

### One writer

A lock file makes sure only one process updates an index. Any further
process (a second window, `anything-cli search` while the window is open)
opens the index read-only and reloads it when the writer commits.

## Reading documents (`extract/`, `worker.rs`)

| Format | Code |
| --- | --- |
| PDF | `extract/pdf.rs`, using `pdf_oxide` |
| DOCX, XLSX, PPTX, DOC, XLS, PPT | `extract/office.rs`, using `office_oxide` |
| OpenDocument, EPUB | `extract/zipdoc.rs`, with the XML turned into text by `extract/markup.rs` |
| RTF | `extract/rtf.rs` |
| HTML | `extract/markup.rs`, a forgiving markup-to-text scanner |
| Plain text | `extract/plain.rs`: BOM and encoding detection (`chardetng`, `encoding_rs`), binary detection |

Every parser runs inside `catch_unwind`. Because document parsers handle
untrusted and often damaged input, everything except plain text and HTML is
additionally parsed in a **worker process**: the program's
own executable started with a special argument (which is why `main` of both
programs begins with `anything_core::worker::run_if_worker()`). The parent
sends requests over stdin/stdout, enforces a time limit that grows with the
file size, and starts a new worker when one crashes or is killed. A file
that cannot be read is recorded as such and not tried again until it
changes.

## The window (`crates/anything-gui`)

The window is an immediate-mode egui application.

- `app.rs` — the frame: search bar, status bar, keyboard handling, and the
  polling that turns engine state into what is shown.
- `results.rs` — the result table. Rows are virtual: only visible rows are
  laid out, and their snippets are fetched by a small pool that always
  serves the most recently requested rows first.
- `preview.rs` — the preview pane, paged so that very large documents stay
  responsive.
- `settings.rs` — the settings dialog and the first-run screen.
- `workers.rs` — two tiny primitives: `Latest` (a worker that only ever runs
  the newest job; used for searches and previews, so typing never waits for
  an outdated search) and `Stack` (a last-in-first-out pool; used for
  snippets).
- `icons.rs`, `icon_art.rs`, `theme.rs` — icons are painted as shapes and
  the application icon is generated procedurally, so the program needs no
  image files and no symbol fonts.

Nothing on the UI thread blocks: searches, snippets, previews and folder
dialogs all run on worker threads, and a search that is no longer wanted is
cancelled through a shared flag.

## Testing

- Unit tests live next to the code (`cargo test --workspace`).
- `crates/anything-core/tests/extract_fixtures.rs` reads one real document
  of every supported format.
- `crates/anything-core/tests/engine.rs` drives a whole engine against a
  temporary directory: scanning, incremental updates, live watching,
  crash recovery, read-only followers.
- `crates/anything-cli/tests/cli.rs` runs the command line program end to
  end.

The same tests run on Windows in CI. Locally they can be run for Windows
under Wine:

```sh
rustup target add x86_64-pc-windows-gnu
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine \
    cargo test --target x86_64-pc-windows-gnu -p anything-core -p anything-cli
```
