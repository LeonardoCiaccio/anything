//! What has been recognised, kept on disk.
//!
//! Reading a page takes seconds; a folder of scans takes hours. So every
//! page that was read is written down at once, under a name made from the
//! *contents* of its file and from who read it. A document that is moved,
//! renamed or copied is not read again, an index that is rebuilt gets its
//! scans back in moments, and a long document that was interrupted
//! continues where it stopped.
//!
//! One text file per document: a heading, then for each page a `p` line
//! with its number, the page's words (see [`PageText::encode`]) and an `e`
//! line that seals it. A page without its seal was cut off and does not
//! count.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use super::PageText;

const HEADING: &str = "anything-ocr 1";
/// The list of those who have read into the cache, one to a line.
const READERS: &str = "readers.txt";
const MAX_READERS: usize = 12;
/// Change when pages are prepared differently (resolution, clean-up): what
/// was read before is then no longer what would be read now.
const RECIPE: &str = "recipe 2";
/// This much of the beginning, the middle and the end of a file goes into
/// its name.
const SAMPLE: u64 = 64 << 10;

/// Names one file's contents as read by one recogniser.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    /// `reader` says who reads (see [`super::Recognizer::id`]).
    pub fn for_file(path: &Path, reader: &str) -> io::Result<Key> {
        Ok(Samples::of(path)?.key(reader))
    }
}

/// What of a file goes into its name.
struct Samples {
    len: u64,
    bytes: Vec<u8>,
}

impl Samples {
    fn of(path: &Path) -> io::Result<Samples> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut bytes = Vec::new();
        let mut buffer = vec![0u8; SAMPLE as usize];
        let mut sample = |file: &mut File, from: u64| -> io::Result<()> {
            file.seek(SeekFrom::Start(from))?;
            let mut filled = 0;
            while filled < buffer.len() {
                match file.read(&mut buffer[filled..])? {
                    0 => break,
                    n => filled += n,
                }
            }
            bytes.extend_from_slice(&buffer[..filled]);
            Ok(())
        };
        sample(&mut file, 0)?;
        if len > SAMPLE {
            sample(&mut file, len - SAMPLE)?;
        }
        if len > 3 * SAMPLE {
            sample(&mut file, (len - SAMPLE) / 2)?;
        }
        Ok(Samples { len, bytes })
    }

    fn key(&self, reader: &str) -> Key {
        let mut hash = Sha256::new();
        hash.update(RECIPE.as_bytes());
        hash.update([0]);
        hash.update(reader.as_bytes());
        hash.update([0]);
        hash.update(self.len.to_le_bytes());
        hash.update(&self.bytes);
        let digest = hash.finalize();
        let mut name = String::with_capacity(32);
        for byte in &digest[..16] {
            use std::fmt::Write;
            let _ = write!(name, "{byte:02x}");
        }
        Key(name)
    }
}

/// The pages of one document that have been read so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub pages: BTreeMap<u32, PageText>,
    /// How many pages the file has, once a page of it has been read.
    pub count: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: PathBuf) -> Cache {
        Cache { dir }
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.dir.join(&key.0[..2]).join(format!("{}.txt", key.0))
    }

    /// What is known about the document. Nothing is not an error.
    pub fn load(&self, key: &Key) -> Entry {
        match fs::read_to_string(self.file(key)) {
            Ok(text) => parse(&text),
            Err(_) => Entry::default(),
        }
    }

    /// Add a page that was just read, of a file that has `count` pages.
    pub fn add_page(&self, key: &Key, page: u32, count: u32, text: &PageText) -> io::Result<()> {
        let path = self.file(key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut record = String::new();
        if !path.exists() {
            record.push_str(HEADING);
        }
        // On a line of its own, whatever an interrupted write left behind.
        record.push_str(&format!("\nn {count}\np {page}\n"));
        text.encode(&mut record);
        record.push_str(&format!("e {page}\n"));
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        // One write: a record is either there or cut off, never interleaved.
        file.write_all(record.as_bytes())
    }

    /// Remember that `reader` (see [`super::Recognizer::id`]) reads into
    /// this cache from now on.
    pub fn note_reader(&self, reader: &str) -> io::Result<()> {
        let mut readers = self.readers();
        if readers.first().map(String::as_str) == Some(reader) {
            return Ok(());
        }
        readers.retain(|known| known != reader);
        readers.insert(0, reader.to_string());
        readers.truncate(MAX_READERS);
        fs::create_dir_all(&self.dir)?;
        fs::write(self.dir.join(READERS), readers.join("\n") + "\n")
    }

    /// Who has read into this cache, the latest first.
    pub fn readers(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join(READERS))
            .map(|text| {
                text.lines()
                    .filter(|line| !line.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The words of page `page` (counted from 0) of a file, whoever read
    /// them: the languages may have been changed since, and what was read
    /// before is still what is in the index.
    pub fn find_page(&self, path: &Path, page: u32) -> Option<PageText> {
        let readers = self.readers();
        if readers.is_empty() {
            return None;
        }
        let samples = Samples::of(path).ok()?;
        readers
            .iter()
            .find_map(|reader| self.load(&samples.key(reader)).pages.remove(&page))
    }

    /// Total size of everything kept.
    pub fn size(&self) -> u64 {
        self.files().iter().map(|(_, len, _)| len).sum()
    }

    fn files(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut files = Vec::new();
        let Ok(shelves) = fs::read_dir(&self.dir) else {
            return files;
        };
        for shelf in shelves.flatten() {
            let Ok(entries) = fs::read_dir(shelf.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata() {
                    if metadata.is_file() {
                        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        files.push((entry.path(), metadata.len(), modified));
                    }
                }
            }
        }
        files
    }

    /// Forget the documents read longest ago until at most `max_bytes` are
    /// kept. Returns how many were forgotten.
    pub fn prune(&self, max_bytes: u64) -> usize {
        let mut files = self.files();
        let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
        if total <= max_bytes {
            return 0;
        }
        files.sort_by_key(|(_, _, modified)| *modified);
        let mut removed = 0;
        for (path, len, _) in files {
            // Leave some room, so that this does not run after every page.
            if total <= max_bytes / 10 * 9 {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= len;
                removed += 1;
            }
        }
        removed
    }
}

fn parse(text: &str) -> Entry {
    let mut entry = Entry::default();
    let Some(body) = text.strip_prefix(HEADING) else {
        return entry;
    };
    // The page being read: its number and where its words start.
    let mut open: Option<(u32, usize)> = None;
    let mut at = 0;
    while at < body.len() {
        let end = body[at..].find('\n').map_or(body.len(), |i| at + i);
        let line = &body[at..end];
        let next = (end + 1).min(body.len());
        if let Some(number) = line.strip_prefix("p ") {
            // Whatever was open was never sealed: it was cut off.
            open = number.parse().ok().map(|page| (page, next));
        } else if let Some(number) = line.strip_prefix("e ") {
            if let Some((page, start)) = open.take() {
                if number.parse() == Ok(page) {
                    if let Some(words) = PageText::decode(&body[start..at]) {
                        entry.pages.insert(page, words);
                    }
                }
            }
        } else if let Some(number) = line.strip_prefix("n ") {
            // Written in front of every page; a page it interrupts was cut
            // off.
            open = None;
            entry.count = number.parse().ok().or(entry.count);
        } else if !(line.starts_with("w ") || line == "l") {
            // Not part of a page: the remains of an interrupted write.
            open = None;
        }
        at = next;
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::super::Word;
    use super::*;

    fn page(words: &[&str]) -> PageText {
        PageText {
            lines: vec![words
                .iter()
                .enumerate()
                .map(|(i, text)| Word {
                    text: text.to_string(),
                    rect: [i as u16 * 100, 50, 90, 20],
                })
                .collect()],
        }
    }

    #[test]
    fn a_page_is_found_whoever_read_it() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path().join("ocr"));
        let file = tmp.path().join("scan.pdf");
        fs::write(&file, b"%PDF-1.4 pretend").unwrap();
        // Nobody has read anything yet.
        assert_eq!(cache.readers(), Vec::<String>::new());
        assert_eq!(cache.find_page(&file, 0), None);

        cache.note_reader("tesseract 5/eng").unwrap();
        let english = Key::for_file(&file, "tesseract 5/eng").unwrap();
        cache.add_page(&english, 0, 2, &page(&["first"])).unwrap();
        assert_eq!(cache.find_page(&file, 0), Some(page(&["first"])));
        assert_eq!(cache.find_page(&file, 1), None);

        // Another language is chosen: what was read before is still found,
        // and what is read now comes first.
        cache.note_reader("tesseract 5/deu").unwrap();
        cache.note_reader("tesseract 5/deu").unwrap();
        assert_eq!(cache.readers(), ["tesseract 5/deu", "tesseract 5/eng"]);
        assert_eq!(cache.find_page(&file, 0), Some(page(&["first"])));
        let german = Key::for_file(&file, "tesseract 5/deu").unwrap();
        cache.add_page(&german, 0, 2, &page(&["erste"])).unwrap();
        cache.add_page(&german, 1, 2, &page(&["zweite"])).unwrap();
        assert_eq!(cache.find_page(&file, 0), Some(page(&["erste"])));
        assert_eq!(cache.find_page(&file, 1), Some(page(&["zweite"])));
        // Back again: the list is turned round, nothing is lost.
        cache.note_reader("tesseract 5/eng").unwrap();
        assert_eq!(cache.readers(), ["tesseract 5/eng", "tesseract 5/deu"]);
        assert_eq!(cache.find_page(&file, 0), Some(page(&["first"])));
        assert_eq!(cache.find_page(&file, 1), Some(page(&["zweite"])));

        // The list is not one of the documents.
        assert_eq!(cache.prune(0), 2);
        assert_eq!(cache.readers().len(), 2);
        assert_eq!(cache.find_page(&tmp.path().join("gone.pdf"), 0), None);
    }

    #[test]
    fn pages_are_kept_as_they_come() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path().join("ocr"));
        let file = tmp.path().join("scan.pdf");
        fs::write(&file, b"%PDF-1.4 pretend").unwrap();
        let key = Key::for_file(&file, "tesseract 5/eng").unwrap();

        assert_eq!(cache.load(&key), Entry::default());
        assert_eq!(cache.size(), 0);
        cache
            .add_page(&key, 3, 4, &page(&["third", "page"]))
            .unwrap();
        cache.add_page(&key, 0, 4, &page(&["first"])).unwrap();
        cache.add_page(&key, 1, 4, &PageText::default()).unwrap();
        let entry = cache.load(&key);
        assert_eq!(entry.count, Some(4));
        assert_eq!(entry.pages.len(), 3);
        assert_eq!(entry.pages[&3].text(), "third page");
        assert_eq!(entry.pages[&0].text(), "first");
        assert!(entry.pages[&1].is_empty());
        assert!(cache.size() > 0);

        // A page read again replaces the earlier reading.
        cache.add_page(&key, 0, 4, &page(&["better"])).unwrap();
        assert_eq!(cache.load(&key).pages[&0].text(), "better");
    }

    #[test]
    fn a_page_that_was_cut_off_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path().to_path_buf());
        let file = tmp.path().join("scan.png");
        fs::write(&file, b"png").unwrap();
        let key = Key::for_file(&file, "r").unwrap();
        cache.add_page(&key, 0, 4, &page(&["whole"])).unwrap();
        cache.add_page(&key, 1, 4, &page(&["cut", "off"])).unwrap();
        let path = cache.file(&key);
        let text = fs::read_to_string(&path).unwrap();
        // Lose the seal of the last page and half of its last word.
        let cut = text.rfind("off").unwrap() + 1;
        fs::write(&path, &text[..cut]).unwrap();
        let entry = cache.load(&key);
        assert_eq!(entry.pages.len(), 1);
        assert_eq!(entry.pages[&0].text(), "whole");
        // What is added after the remains is not lost to them.
        cache.add_page(&key, 2, 4, &page(&["later"])).unwrap();
        let entry = cache.load(&key);
        assert_eq!(entry.pages.keys().copied().collect::<Vec<_>>(), [0, 2]);
        assert_eq!(entry.pages[&2].text(), "later");
        // Nor is a page whose seal names another page taken for whole.
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("e 2\n", "e 5\n")).unwrap();
        assert_eq!(cache.load(&key).pages.len(), 1);

        fs::write(&path, "something else entirely").unwrap();
        assert_eq!(cache.load(&key), Entry::default());
    }

    #[test]
    fn names_follow_the_contents_not_the_place() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.pdf");
        let b = tmp.path().join("elsewhere.pdf");
        let mut contents = vec![7u8; 300_000];
        fs::write(&a, &contents).unwrap();
        fs::write(&b, &contents).unwrap();
        let key = Key::for_file(&a, "reader").unwrap();
        assert_eq!(key, Key::for_file(&b, "reader").unwrap());
        // Another reader reads differently.
        assert_ne!(key, Key::for_file(&a, "another reader").unwrap());
        // A change in the middle, at the end, or in length is another file.
        contents[150_000] = 8;
        fs::write(&b, &contents).unwrap();
        assert_ne!(key, Key::for_file(&b, "reader").unwrap());
        contents[150_000] = 7;
        *contents.last_mut().unwrap() = 8;
        fs::write(&b, &contents).unwrap();
        assert_ne!(key, Key::for_file(&b, "reader").unwrap());
        contents.pop();
        fs::write(&b, &contents).unwrap();
        assert_ne!(key, Key::for_file(&b, "reader").unwrap());
        assert!(Key::for_file(&tmp.path().join("missing"), "reader").is_err());
        // Small and empty files have names too.
        fs::write(&b, b"").unwrap();
        assert_eq!(Key::for_file(&b, "reader").unwrap().0.len(), 32);
    }

    #[test]
    fn the_oldest_readings_are_forgotten_first() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path().join("ocr"));
        let mut keys = Vec::new();
        for i in 0..10u8 {
            let file = tmp.path().join(format!("{i}.png"));
            fs::write(&file, [i; 100]).unwrap();
            let key = Key::for_file(&file, "r").unwrap();
            cache
                .add_page(&key, 0, 1, &page(&["some", "words", "here"]))
                .unwrap();
            // Older, the lower the number.
            let age = std::time::Duration::from_secs(1000 - i as u64 * 10);
            let file = File::options().append(true).open(cache.file(&key)).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
            keys.push(key);
        }
        let size = cache.size();
        assert_eq!(cache.prune(size), 0);
        let removed = cache.prune(size / 2);
        assert!((5..=7).contains(&removed), "{removed}");
        assert!(cache.size() <= size / 2);
        assert!(cache.load(&keys[0]).pages.is_empty());
        assert_eq!(cache.load(&keys[9]).pages.len(), 1);
    }
}
